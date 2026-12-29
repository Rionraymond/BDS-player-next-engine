#![forbid(unsafe_code)]

//! BDS1 v1 container implementation. The established on-disk layout remains
//! the 44-byte .bds header + UTF-8 JSON metadata + Radix-3 payload.

pub mod modulator;
mod simd;
pub mod dsp;
pub mod encoder;
pub mod dsd;
pub mod decoder;
#[cfg(target_arch = "wasm32")]
pub mod wasm_api;

use serde_json::Value;
use std::convert::TryFrom;
use std::io::{Read, Seek, SeekFrom, Write};

pub const HEADER_SIZE: usize = 44;
pub const MAX_METADATA_SIZE: usize = 1_048_576;
const MAX_READ_CHUNK: usize = 16 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Error { Truncated(&'static str), Invalid(&'static str), Unsupported(&'static str), Overflow(&'static str), Checksum(&'static str), Io(&'static str) }
impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Error::Truncated(s)=>write!(f,"truncated {s}"), Error::Invalid(s)=>write!(f,"invalid {s}"),
            Error::Unsupported(s)=>write!(f,"unsupported {s}"), Error::Overflow(s)=>write!(f,"integer overflow: {s}"),
            Error::Checksum(s)=>write!(f,"checksum mismatch: {s}"), Error::Io(s)=>write!(f,"I/O error: {s}"),
        }
    }
}
impl std::error::Error for Error {}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Profile { Bds4, Bds8 }
impl Profile {
    pub fn osr(self)->u16 { match self { Self::Bds4=>32, Self::Bds8=>64 } }
    pub fn from_osr(osr:u16)->Result<Self,Error>{match osr{32=>Ok(Self::Bds4),64=>Ok(Self::Bds8),_=>Err(Error::Unsupported("BDS1 OSR; supported profiles are 32 and 64"))}}
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Header {
    pub version:u16, pub header_size:u16, pub sample_rate:u32, pub bit_depth:u8,
    pub channels:u8, pub osr:u16, pub frame_count:u64, pub payload_size:u64,
    pub payload_crc32:u32, pub metadata_size:u32,
}
impl Header {
    pub fn parse(bytes:&[u8], actual_file_size:usize)->Result<Self,Error>{
        if bytes.len()<HEADER_SIZE{return Err(Error::Truncated("BDS1 header"));}
        if &bytes[0..4]!=b"BDS1"{return Err(Error::Invalid("BDS1 magic"));}
        let version=u16le(bytes,4);let header_size=u16le(bytes,6);
        if version!=1{return Err(Error::Unsupported("BDS1 container version"));}
        if header_size as usize!=HEADER_SIZE{return Err(Error::Invalid("BDS1 header size"));}
        let sample_rate=u32le(bytes,8);let bit_depth=bytes[12];let channels=bytes[13];let osr=u16le(bytes,14);
        if u32le(bytes,16)!=0{return Err(Error::Invalid("BDS1 reserved field"));}
        let frame_count=u64le(bytes,20);let payload_size=u64le(bytes,28);
        let payload_crc32=u32le(bytes,36);let metadata_size=u32le(bytes,40);
        if sample_rate==0||frame_count==0||payload_size==0{return Err(Error::Invalid("BDS1 zero rate/frame/payload field"));}
        if channels!=2{return Err(Error::Unsupported("BDS1 legacy codec currently supports stereo files only"));}
        if !matches!(bit_depth,16|24){return Err(Error::Unsupported("BDS1 PCM bit depth; supported values are 16 and 24"));}
        let profile=Profile::from_osr(osr)?;
        if profile==Profile::Bds4 && sample_rate >= 192_000{return Err(Error::Invalid("BDS4 / OSR32 is not valid at 192 kHz or above; use BDS8 / OSR64"));}
        if metadata_size==0||metadata_size as usize>MAX_METADATA_SIZE{return Err(Error::Invalid("BDS1 metadata size limit"));}
        let symbols=frame_count.checked_mul(channels as u64).and_then(|v|v.checked_mul(osr as u64)).ok_or(Error::Overflow("BDS1 symbol count"))?;
        let expected=symbols.checked_add(4).ok_or(Error::Overflow("BDS1 payload rounding"))?/5;
        if payload_size!=expected{return Err(Error::Invalid("BDS1 payload length does not match frame/channel/OSR geometry"));}
        let total=(HEADER_SIZE as u64).checked_add(metadata_size as u64).and_then(|v|v.checked_add(payload_size)).ok_or(Error::Overflow("BDS1 file size"))?;
        if total!=actual_file_size as u64{return Err(Error::Invalid("BDS1 file size mismatch"));}
        Ok(Self{version,header_size,sample_rate,bit_depth,channels,osr,frame_count,payload_size,payload_crc32,metadata_size})
    }
    pub fn profile(&self)->Profile{Profile::from_osr(self.osr).expect("validated OSR")}
    pub fn symbol_count(&self)->u64{self.frame_count*self.channels as u64*self.osr as u64}
}

#[derive(Debug)]
pub struct BdsFile<'a>{pub header:Header,pub metadata:Value,pub metadata_bytes:&'a [u8],pub payload:&'a [u8]}

pub fn crc32(bytes:&[u8])->u32{let mut c=0xffff_ffffu32;for &b in bytes{c^=b as u32;for _ in 0..8{let mask=0u32.wrapping_sub(c&1);c=(c>>1)^(0xedb8_8320&mask);}}!c}

pub fn pack_five_symbols(symbols:&[i8])->Option<u8>{
    if symbols.len()!=5{return None;}let weights=[81u16,27,9,3,1];let mut value=0u16;
    for(i,s)in symbols.iter().enumerate(){let trit=match s{-1=>0,0=>1,1=>2,_=>return None};value+=trit*weights[i];}
    u8::try_from(value).ok()
}

fn validate_payload(payload:&[u8],symbol_count:u64)->Result<(),Error>{
    if payload.iter().any(|&b|b>242){return Err(Error::Invalid("BDS1 Radix-3 payload byte outside 0..242"));}
    let rem=(symbol_count%5) as usize;
    if rem!=0{let last=*payload.last().ok_or(Error::Invalid("empty BDS1 payload"))? as u16;let mut digits=[0u8;5];let mut v=last;for i in(0..5).rev(){digits[i]=(v%3)as u8;v/=3;}if digits[rem..].iter().any(|&d|d!=1){return Err(Error::Invalid("BDS1 non-neutral final padding"));}}
    Ok(())
}

pub(crate) fn validate_metadata(header:&Header,metadata:&Value)->Result<(),Error>{
    if !metadata.is_object(){return Err(Error::Invalid("BDS1 metadata must be a JSON object"));}
    if let Some(value)=metadata.get("osr"){if value.as_u64()!=Some(header.osr as u64){return Err(Error::Invalid("BDS1 metadata OSR does not match header"));}}
    if let Some(value)=metadata.get("profile"){let expected=match header.profile(){Profile::Bds4=>"BDS4",Profile::Bds8=>"BDS8"};if value.as_str()!=Some(expected){return Err(Error::Invalid("BDS1 metadata profile does not match header"));}}
    if let Some(value)=metadata.get("codec"){if value.as_str()!=Some("BDS"){return Err(Error::Invalid("BDS1 metadata codec identity"));}}
    Ok(())
}

pub fn parse_bds(bytes:&[u8])->Result<BdsFile<'_>,Error>{
    let header=Header::parse(bytes,bytes.len())?;
    let m0=HEADER_SIZE;let m1=m0.checked_add(header.metadata_size as usize).ok_or(Error::Overflow("BDS1 metadata end"))?;
    let metadata_bytes=bytes.get(m0..m1).ok_or(Error::Truncated("BDS1 JSON metadata"))?;
    let metadata:Value=serde_json::from_slice(metadata_bytes).map_err(|_|Error::Invalid("BDS1 JSON metadata"))?;
    validate_metadata(&header,&metadata)?;
    let p1=m1.checked_add(header.payload_size as usize).ok_or(Error::Overflow("BDS1 payload end"))?;
    let payload=bytes.get(m1..p1).ok_or(Error::Truncated("BDS1 payload"))?;
    validate_payload(payload,header.symbol_count())?;
    if crc32(payload)!=header.payload_crc32{return Err(Error::Checksum("BDS1 payload CRC32"));}
    Ok(BdsFile{header,metadata,metadata_bytes,payload})
}

#[derive(Debug,Clone)]
pub struct WriterConfig{pub sample_rate:u32,pub bit_depth:u8,pub channels:u8,pub profile:Profile,pub frame_count:u64}
pub struct BdsWriter<W:Write+Seek>{sink:W,config:WriterConfig,metadata:Vec<u8>,payload_written:u64,crc:u32,last_byte:Option<u8>}
impl<W:Write+Seek>BdsWriter<W>{
    pub fn new(mut sink:W,config:WriterConfig,metadata:&Value)->Result<Self,Error>{
        if config.sample_rate==0||config.frame_count==0||config.channels!=2||!matches!(config.bit_depth,16|24){return Err(Error::Invalid("BDS1 writer configuration"));}
        if config.profile==Profile::Bds4 && config.sample_rate >= 192_000{return Err(Error::Invalid("BDS4 / OSR32 is not valid at 192 kHz or above; use BDS8 / OSR64"));}
        if !metadata.is_object(){return Err(Error::Invalid("BDS1 metadata must be JSON object"));}
        if let Some(value)=metadata.get("osr"){if value.as_u64()!=Some(config.profile.osr() as u64){return Err(Error::Invalid("BDS1 writer metadata OSR mismatch"));}}
        if let Some(value)=metadata.get("profile"){let expected=match config.profile{Profile::Bds4=>"BDS4",Profile::Bds8=>"BDS8"};if value.as_str()!=Some(expected){return Err(Error::Invalid("BDS1 writer metadata profile mismatch"));}}
        if let Some(value)=metadata.get("codec"){if value.as_str()!=Some("BDS"){return Err(Error::Invalid("BDS1 writer metadata codec identity"));}}
        let meta=serde_json::to_vec(metadata).map_err(|_|Error::Invalid("BDS1 metadata serialization"))?;
        if meta.is_empty()||meta.len()>MAX_METADATA_SIZE{return Err(Error::Invalid("BDS1 metadata size limit"));}
        let symbols=config.frame_count.checked_mul(config.channels as u64).and_then(|v|v.checked_mul(config.profile.osr() as u64)).ok_or(Error::Overflow("BDS1 writer symbol count"))?;
        let _payload_size=symbols.checked_add(4).ok_or(Error::Overflow("BDS1 writer payload rounding"))?/5;
        sink.seek(SeekFrom::Start(0)).map_err(|_|Error::Io("seek BDS1 output"))?;
        sink.write_all(&[0u8;HEADER_SIZE]).map_err(|_|Error::Io("reserve BDS1 header"))?;
        sink.write_all(&meta).map_err(|_|Error::Io("write BDS1 metadata"))?;
        Ok(Self{sink,config,metadata:meta,payload_written:0,crc:0xffff_ffff,last_byte:None})
    }
    /// Replace JSON metadata with an equal-length document after streaming data is known.
    /// The BDS1 header and payload offsets remain unchanged.
    pub fn replace_metadata(&mut self, metadata: &Value) -> Result<(), Error> {
        let replacement = serde_json::to_vec(metadata)
            .map_err(|_| Error::Invalid("BDS1 metadata serialization"))?;
        if replacement.len() != self.metadata.len() || replacement.is_empty()
            || replacement.len() > MAX_METADATA_SIZE {
            return Err(Error::Invalid("BDS1 metadata replacement length"));
        }
        self.sink.seek(SeekFrom::Start(HEADER_SIZE as u64))
            .map_err(|_| Error::Io("seek BDS1 metadata"))?;
        self.sink.write_all(&replacement).map_err(|_| Error::Io("rewrite BDS1 metadata"))?;
        self.sink.seek(SeekFrom::End(0)).map_err(|_| Error::Io("restore BDS1 output end"))?;
        self.metadata = replacement;
        Ok(())
    }

    pub fn write_payload(&mut self,bytes:&[u8])->Result<(),Error>{
        let symbols=self.config.frame_count.checked_mul(self.config.channels as u64).and_then(|v|v.checked_mul(self.config.profile.osr() as u64)).ok_or(Error::Overflow("BDS1 writer symbol count"))?;
        let expected=symbols.div_ceil(5);
        let next=self.payload_written.checked_add(bytes.len() as u64).ok_or(Error::Overflow("BDS1 payload bytes"))?;
        if next>expected{return Err(Error::Invalid("BDS1 writer payload exceeds declared geometry"));}
        if bytes.iter().any(|&b|b>242){return Err(Error::Invalid("BDS1 writer Radix-3 byte range"));}
        self.sink.write_all(bytes).map_err(|_|Error::Io("write BDS1 payload"))?;
        for &b in bytes{self.crc^=b as u32;for _ in 0..8{let mask=0u32.wrapping_sub(self.crc&1);self.crc=(self.crc>>1)^(0xedb8_8320&mask);}}
        if let Some(&last)=bytes.last(){self.last_byte=Some(last);}
        self.payload_written=next;Ok(())
    }
    pub fn finalize(mut self)->Result<W,Error>{
        let symbols=self.config.frame_count*self.config.channels as u64*self.config.profile.osr() as u64;
        let expected=symbols.div_ceil(5);
        if self.payload_written!=expected{return Err(Error::Invalid("BDS1 writer payload length incomplete"));}
        let rem=(symbols%5)as usize;
        if rem!=0{let mut v=self.last_byte.ok_or(Error::Invalid("BDS1 missing final payload byte"))? as u16;let mut digits=[0u8;5];for i in(0..5).rev(){digits[i]=(v%3)as u8;v/=3;}if digits[rem..].iter().any(|&d|d!=1){return Err(Error::Invalid("BDS1 non-neutral final padding"));}}
        let mut h=[0u8;HEADER_SIZE];h[0..4].copy_from_slice(b"BDS1");put16(&mut h,4,1);put16(&mut h,6,HEADER_SIZE as u16);put32(&mut h,8,self.config.sample_rate);h[12]=self.config.bit_depth;h[13]=self.config.channels;put16(&mut h,14,self.config.profile.osr());put64(&mut h,20,self.config.frame_count);put64(&mut h,28,expected);put32(&mut h,36,!self.crc);put32(&mut h,40,self.metadata.len()as u32);
        self.sink.seek(SeekFrom::Start(0)).map_err(|_|Error::Io("seek BDS1 header"))?;self.sink.write_all(&h).map_err(|_|Error::Io("write BDS1 header"))?;self.sink.seek(SeekFrom::End(0)).map_err(|_|Error::Io("restore BDS1 output end"))?;self.sink.flush().map_err(|_|Error::Io("flush BDS1 file"))?;Ok(self.sink)
    }
}

/// Incremental BDS1 v1 payload validator/CRC accumulator for externally spooled output.
/// The caller writes prefix(), each payload chunk, and finally patches the returned header
/// at byte offset zero. The file remains one contiguous payload with no chunk index.
pub struct BdsStreamWriter {
    config: WriterConfig,
    metadata: Vec<u8>,
    expected_payload: u64,
    payload_written: u64,
    crc: u32,
    last_byte: Option<u8>,
}
impl BdsStreamWriter {
    pub fn new(config: WriterConfig, metadata: &Value) -> Result<Self, Error> {
        if config.sample_rate == 0 || config.frame_count == 0 || config.channels != 2
            || !matches!(config.bit_depth, 16 | 24) {
            return Err(Error::Invalid("BDS1 writer configuration"));
        }
        if config.profile == Profile::Bds4 && config.sample_rate >= 192_000 {
            return Err(Error::Invalid("BDS4 / OSR32 is not valid at 192 kHz or above; use BDS8 / OSR64"));
        }
        if !metadata.is_object() { return Err(Error::Invalid("BDS1 metadata must be JSON object")); }
        if let Some(value) = metadata.get("osr") {
            if value.as_u64() != Some(config.profile.osr() as u64) {
                return Err(Error::Invalid("BDS1 writer metadata OSR mismatch"));
            }
        }
        if let Some(value) = metadata.get("profile") {
            let expected = match config.profile { Profile::Bds4 => "BDS4", Profile::Bds8 => "BDS8" };
            if value.as_str() != Some(expected) {
                return Err(Error::Invalid("BDS1 writer metadata profile mismatch"));
            }
        }
        if let Some(value) = metadata.get("codec") {
            if value.as_str() != Some("BDS") {
                return Err(Error::Invalid("BDS1 writer metadata codec identity"));
            }
        }
        let metadata = serde_json::to_vec(metadata)
            .map_err(|_| Error::Invalid("BDS1 metadata serialization"))?;
        if metadata.is_empty() || metadata.len() > MAX_METADATA_SIZE {
            return Err(Error::Invalid("BDS1 metadata size limit"));
        }
        let symbols = config.frame_count.checked_mul(config.channels as u64)
            .and_then(|v| v.checked_mul(config.profile.osr() as u64))
            .ok_or(Error::Overflow("BDS1 writer symbol count"))?;
        let expected_payload = symbols.checked_add(4)
            .ok_or(Error::Overflow("BDS1 writer payload rounding"))? / 5;
        Ok(Self {
            config, metadata, expected_payload, payload_written: 0,
            crc: 0xffff_ffff, last_byte: None,
        })
    }

    /// Placeholder 44-byte header followed by the final UTF-8 JSON metadata.
    pub fn prefix(&self) -> Vec<u8> {
        let mut prefix = vec![0u8; HEADER_SIZE];
        prefix.extend_from_slice(&self.metadata);
        prefix
    }

    pub fn metadata_size(&self) -> usize { self.metadata.len() }
    pub fn metadata_bytes(&self) -> &[u8] { &self.metadata }

    /// Replace metadata with an equal-length JSON document so external streamers
    /// can patch the reserved metadata region without moving the payload.
    pub fn replace_metadata(&mut self, metadata: &Value) -> Result<(), Error> {
        let replacement = serde_json::to_vec(metadata)
            .map_err(|_| Error::Invalid("BDS1 metadata serialization"))?;
        if replacement.len() != self.metadata.len() || replacement.is_empty()
            || replacement.len() > MAX_METADATA_SIZE {
            return Err(Error::Invalid("BDS1 metadata replacement length"));
        }
        self.metadata = replacement;
        Ok(())
    }

    pub fn payload_written(&self) -> u64 { self.payload_written }
    pub fn expected_payload_size(&self) -> u64 { self.expected_payload }

    /// Validate, account for CRC32, and accept one contiguous payload block.
    pub fn write_payload(&mut self, bytes: &[u8]) -> Result<(), Error> {
        let next = self.payload_written.checked_add(bytes.len() as u64)
            .ok_or(Error::Overflow("BDS1 payload bytes"))?;
        if next > self.expected_payload {
            return Err(Error::Invalid("BDS1 writer payload exceeds declared geometry"));
        }
        if bytes.iter().any(|&byte| byte > 242) {
            return Err(Error::Invalid("BDS1 writer Radix-3 byte range"));
        }
        for &byte in bytes {
            self.crc ^= byte as u32;
            for _ in 0..8 {
                let mask = 0u32.wrapping_sub(self.crc & 1);
                self.crc = (self.crc >> 1) ^ (0xedb8_8320 & mask);
            }
        }
        if let Some(&last) = bytes.last() { self.last_byte = Some(last); }
        self.payload_written = next;
        Ok(())
    }

    /// Finalize and return the 44-byte header to patch at file offset zero.
    pub fn finalize(self) -> Result<[u8; HEADER_SIZE], Error> {
        if self.payload_written != self.expected_payload {
            return Err(Error::Invalid("BDS1 writer payload length incomplete"));
        }
        let symbols = self.config.frame_count * self.config.channels as u64
            * self.config.profile.osr() as u64;
        let remainder = (symbols % 5) as usize;
        if remainder != 0 {
            let mut value = self.last_byte
                .ok_or(Error::Invalid("BDS1 missing final payload byte"))? as u16;
            let mut digits = [0u8; 5];
            for index in (0..5).rev() {
                digits[index] = (value % 3) as u8;
                value /= 3;
            }
            if digits[remainder..].iter().any(|&digit| digit != 1) {
                return Err(Error::Invalid("BDS1 non-neutral final padding"));
            }
        }
        let mut header = [0u8; HEADER_SIZE];
        header[0..4].copy_from_slice(b"BDS1");
        put16(&mut header, 4, 1);
        put16(&mut header, 6, HEADER_SIZE as u16);
        put32(&mut header, 8, self.config.sample_rate);
        header[12] = self.config.bit_depth;
        header[13] = self.config.channels;
        put16(&mut header, 14, self.config.profile.osr());
        put64(&mut header, 20, self.config.frame_count);
        put64(&mut header, 28, self.expected_payload);
        put32(&mut header, 36, !self.crc);
        put32(&mut header, 40, self.metadata.len() as u32);
        Ok(header)
    }
}

pub struct BdsStreamReader<R:Read+Seek>{input:R,pub header:Header,pub metadata:Value,payload_remaining:u64,crc:u32,last_byte:Option<u8>}
impl<R:Read+Seek>BdsStreamReader<R>{
    pub fn new(mut input:R)->Result<Self,Error>{
        let size=input.seek(SeekFrom::End(0)).map_err(|_|Error::Io("measure BDS1 input"))?;
        let actual=usize::try_from(size).map_err(|_|Error::Overflow("BDS1 file size"))?;
        input.seek(SeekFrom::Start(0)).map_err(|_|Error::Io("rewind BDS1 input"))?;
        let mut h=[0u8;HEADER_SIZE];input.read_exact(&mut h).map_err(|_|Error::Truncated("BDS1 header"))?;
        let header=Header::parse(&h,actual)?;
        let mut mb=vec![0u8;header.metadata_size as usize];input.read_exact(&mut mb).map_err(|_|Error::Truncated("BDS1 metadata"))?;
        let metadata:Value=serde_json::from_slice(&mb).map_err(|_|Error::Invalid("BDS1 JSON metadata"))?;
        validate_metadata(&header,&metadata)?;
        let payload_remaining=header.payload_size;
        Ok(Self{input,header,metadata,payload_remaining,crc:0xffff_ffff,last_byte:None})
    }
    pub fn read_payload_chunk(&mut self,buffer:&mut[u8])->Result<usize,Error>{
        if self.payload_remaining==0{return Ok(0);}
        if buffer.is_empty(){return Err(Error::Invalid("BDS1 empty caller buffer"));}
        let n=usize::try_from(self.payload_remaining.min(buffer.len()as u64).min(MAX_READ_CHUNK as u64)).map_err(|_|Error::Overflow("BDS1 read size"))?;
        self.input.read_exact(&mut buffer[..n]).map_err(|_|Error::Truncated("BDS1 payload"))?;
        if buffer[..n].iter().any(|&b|b>242){return Err(Error::Invalid("BDS1 Radix-3 payload byte range"));}
        for &b in &buffer[..n]{self.crc^=b as u32;for _ in 0..8{let mask=0u32.wrapping_sub(self.crc&1);self.crc=(self.crc>>1)^(0xedb8_8320&mask);}}
        self.last_byte=Some(buffer[n-1]);self.payload_remaining-=n as u64;Ok(n)
    }
    pub fn finish(self)->Result<R,Error>{
        if self.payload_remaining!=0{return Err(Error::Invalid("BDS1 payload not fully consumed"));}
        let rem=(self.header.symbol_count()%5)as usize;
        if rem!=0{let mut v=self.last_byte.ok_or(Error::Invalid("BDS1 missing final payload byte"))? as u16;let mut digits=[0u8;5];for i in(0..5).rev(){digits[i]=(v%3)as u8;v/=3;}if digits[rem..].iter().any(|&d|d!=1){return Err(Error::Invalid("BDS1 non-neutral final padding"));}}
        if self.header.payload_crc32!=!self.crc{return Err(Error::Checksum("BDS1 payload CRC32"));}
        Ok(self.input)
    }
}

fn u16le(b:&[u8],o:usize)->u16{u16::from_le_bytes([b[o],b[o+1]])}
fn u32le(b:&[u8],o:usize)->u32{u32::from_le_bytes(b[o..o+4].try_into().unwrap())}
fn u64le(b:&[u8],o:usize)->u64{u64::from_le_bytes(b[o..o+8].try_into().unwrap())}
fn put16(b:&mut[u8],o:usize,v:u16){b[o..o+2].copy_from_slice(&v.to_le_bytes());}
fn put32(b:&mut[u8],o:usize,v:u32){b[o..o+4].copy_from_slice(&v.to_le_bytes());}
fn put64(b:&mut[u8],o:usize,v:u64){b[o..o+8].copy_from_slice(&v.to_le_bytes());}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::modulator::TernaryPacker;
    use std::io::Cursor;

    #[test]
    fn streaming_writer_prefix_and_final_header_produce_valid_bds1() {
        let metadata = serde_json::json!({
            "codec": "BDS", "profile": "BDS4", "osr": 32,
            "source": {"kind": "stream-writer-test"}
        });
        let config = WriterConfig {
            sample_rate: 44_100, bit_depth: 16, channels: 2,
            profile: Profile::Bds4, frame_count: 1,
        };
        let mut writer = BdsStreamWriter::new(config, &metadata).unwrap();
        let mut file = writer.prefix();
        assert_eq!(&file[..HEADER_SIZE], &[0u8; HEADER_SIZE]);
        assert_eq!(writer.expected_payload_size(), 13);
        let payload = [121u8; 13];
        writer.write_payload(&payload[..7]).unwrap();
        writer.write_payload(&payload[7..]).unwrap();
        assert_eq!(writer.payload_written(), 13);
        let header = writer.finalize().unwrap();
        file[..HEADER_SIZE].copy_from_slice(&header);
        file.extend_from_slice(&payload);
        let parsed = parse_bds(&file).unwrap();
        assert_eq!(parsed.header.frame_count, 1);
        assert_eq!(parsed.payload, payload);
    }

    #[test]
    fn streaming_writer_rejects_invalid_bytes_overflow_and_non_neutral_padding() {
        let metadata = serde_json::json!({"codec":"BDS","profile":"BDS4","osr":32});
        let config = WriterConfig {
            sample_rate: 44_100, bit_depth: 16, channels: 2,
            profile: Profile::Bds4, frame_count: 1,
        };
        let mut writer = BdsStreamWriter::new(config.clone(), &metadata).unwrap();
        assert_eq!(writer.write_payload(&[243]), Err(Error::Invalid("BDS1 writer Radix-3 byte range")));
        assert_eq!(writer.payload_written(), 0);
        assert_eq!(writer.write_payload(&[121u8; 14]), Err(Error::Invalid("BDS1 writer payload exceeds declared geometry")));
        assert_eq!(writer.payload_written(), 0);

        let mut bad_padding = BdsStreamWriter::new(config, &metadata).unwrap();
        bad_padding.write_payload(&[121u8; 12]).unwrap();
        bad_padding.write_payload(&[120]).unwrap();
        assert_eq!(
            bad_padding.finalize(),
            Err(Error::Invalid("BDS1 non-neutral final padding")),
        );
    }

    #[test]
    fn crc_vector() {
        assert_eq!(crc32(b"123456789"), 0xcbf43926);
    }

    #[test]
    fn radix3_packing() {
        assert_eq!(pack_five_symbols(&[-1, 0, 1, -1, 0]), Some(46));
        assert_eq!(pack_five_symbols(&[0, 0, 0, 0, 0]), Some(121));
        assert_eq!(pack_five_symbols(&[1, 1, 1, 1, 1]), Some(242));
    }

    #[test]
    fn dsp_symbols_pack_into_legacy_bds1_and_stream_back() {
        // One stereo BDS4 frame contains 64 ternary symbols, so the final
        // radix-3 byte has one neutral padding trit.
        let symbols: Vec<i8> = (0..64).map(|i| match i % 3 { 0 => -1, 1 => 0, _ => 1 }).collect();
        let mut packer = TernaryPacker::new();
        let mut payload = Vec::new();
        payload.extend(packer.push(&symbols[..3]).unwrap());
        payload.extend(packer.push(&symbols[3..41]).unwrap());
        payload.extend(packer.push(&symbols[41..]).unwrap());
        let tail = packer.finish().unwrap();
        assert_eq!(tail.symbol_count, 64);
        assert_eq!(tail.padding_symbols, 1);
        payload.extend(tail.bytes);

        let metadata = serde_json::json!({"codec":"BDS","profile":"BDS4","osr":32});
        let config = WriterConfig {
            sample_rate: 44_100, bit_depth: 24, channels: 2,
            profile: Profile::Bds4, frame_count: 1,
        };
        let mut writer = BdsWriter::new(Cursor::new(Vec::new()), config, &metadata).unwrap();
        for chunk in payload.chunks(4) { writer.write_payload(chunk).unwrap(); }
        let cursor = writer.finalize().unwrap();
        let bytes = cursor.into_inner();
        let parsed = parse_bds(&bytes).unwrap();
        assert_eq!(parsed.header.sample_rate, 44_100);
        assert_eq!(parsed.header.bit_depth, 24);
        assert_eq!(parsed.header.osr, 32);
        assert_eq!(parsed.header.frame_count, 1);
        assert_eq!(parsed.payload, payload.as_slice());

        let mut reader = BdsStreamReader::new(Cursor::new(bytes)).unwrap();
        let mut streamed = Vec::new();
        let mut buffer = [0u8; 7];
        loop {
            let count = reader.read_payload_chunk(&mut buffer).unwrap();
            if count == 0 { break; }
            streamed.extend_from_slice(&buffer[..count]);
        }
        reader.finish().unwrap();
        assert_eq!(streamed, payload);
    }
}

// Research-only DSD mapping tests; never compiled into the production library.
#[cfg(test)]
mod dsd_direct_research;
