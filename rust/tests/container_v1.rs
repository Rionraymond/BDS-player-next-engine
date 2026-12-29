use bds_core::{crc32,pack_five_symbols,parse_bds,BdsStreamReader,BdsWriter,Profile,WriterConfig};
use serde_json::json;
use std::io::Cursor;

fn fixture(osr:u16)->Vec<u8>{
 let meta: &[u8]=if osr==32{br#"{"codec":"BDS","codec_version":"5.3-refinement","osr":32,"packing":"5 ternary symbols per byte, big-endian radix-3 digits","symbol_order":"frame-channel-phase","padding_symbol":0}"#}else{br#"{"codec":"BDS","codec_version":"BDS-Next","osr":64,"profile":"BDS8","packing":"5 ternary symbols per byte, big-endian radix-3 digits","symbol_order":"frame-channel-phase","padding_symbol":0}"#};
 let payload=vec![121u8;if osr==32{13}else{26}];let mut out=vec![0u8;44+meta.len()+payload.len()];
 out[0..4].copy_from_slice(b"BDS1");out[4..6].copy_from_slice(&1u16.to_le_bytes());out[6..8].copy_from_slice(&44u16.to_le_bytes());out[8..12].copy_from_slice(&48_000u32.to_le_bytes());out[12]=16;out[13]=2;out[14..16].copy_from_slice(&osr.to_le_bytes());out[20..28].copy_from_slice(&1u64.to_le_bytes());out[28..36].copy_from_slice(&(payload.len()as u64).to_le_bytes());out[36..40].copy_from_slice(&crc32(&payload).to_le_bytes());out[40..44].copy_from_slice(&(meta.len()as u32).to_le_bytes());out[44..44+meta.len()].copy_from_slice(meta);out[44+meta.len()..].copy_from_slice(&payload);out
}
#[test]fn legacy_bds1_v1_fixture_parses(){let bytes=fixture(32);let b=parse_bds(&bytes).unwrap();assert_eq!(b.header.sample_rate,48_000);assert_eq!(b.header.osr,32);assert_eq!(b.payload.len(),13);}
#[test]fn bds8_uses_same_container_with_osr64(){let bytes=fixture(64);let b=parse_bds(&bytes).unwrap();assert_eq!(b.header.profile(),Profile::Bds8);assert_eq!(b.payload.len(),26);}
#[test]fn writer_round_trip(){let meta=json!({"codec":"BDS","codec_version":"next","osr":32});let payload=vec![121u8;13];let cfg=WriterConfig{sample_rate:48_000,bit_depth:16,channels:2,profile:Profile::Bds4,frame_count:1};let mut w=BdsWriter::new(Cursor::new(Vec::new()),cfg,&meta).unwrap();w.write_payload(&payload).unwrap();let out=w.finalize().unwrap().into_inner();let parsed=parse_bds(&out).unwrap();assert_eq!(parsed.payload,payload);assert_eq!(parsed.header.osr,32);}
#[test]fn stream_reader_validates_incremental_crc(){let mut r=BdsStreamReader::new(Cursor::new(fixture(32))).unwrap();let mut buf=[0u8;5];let mut got=Vec::new();loop{let n=r.read_payload_chunk(&mut buf).unwrap();if n==0{break;}got.extend_from_slice(&buf[..n]);}r.finish().unwrap();assert_eq!(got,vec![121u8;13]);}
#[test]fn payload_corruption_is_rejected(){let mut b=fixture(32);*b.last_mut().unwrap()^=1;assert!(parse_bds(&b).is_err());}
#[test]fn packer_maps_five_trits(){assert_eq!(pack_five_symbols(&[-1,0,1,-1,0]),Some(46));assert_eq!(pack_five_symbols(&[0,0,0,0,0]),Some(121));assert_eq!(pack_five_symbols(&[1,1,1,1,1]),Some(242));}

#[test]
fn bds4_accepts_rates_below_192khz_and_rejects_192khz() {
    let mut bytes = fixture(32);
    bytes[8..12].copy_from_slice(&176_400u32.to_le_bytes());
    assert_eq!(parse_bds(&bytes).unwrap().header.sample_rate, 176_400);
    bytes[8..12].copy_from_slice(&192_000u32.to_le_bytes());
    assert!(parse_bds(&bytes).is_err());
}

#[test]
fn rejects_metadata_osr_that_disagrees_with_header() {
    let mut bytes = fixture(64);
    let marker = br#""osr":64"#;
    let replacement = br#""osr":32"#;
    let pos = bytes.windows(marker.len()).position(|w| w == marker).unwrap();
    bytes[pos..pos + marker.len()].copy_from_slice(replacement);
    assert!(parse_bds(&bytes).is_err());
}

#[test]
fn rejects_non_neutral_final_padding() {
    let mut bytes = fixture(32);
    let last = bytes.len() - 1;
    bytes[last] = 122; // Last radix-3 digit is +1, not the required neutral zero.
    let crc = crc32(&bytes[bytes.len() - 13..]);
    bytes[36..40].copy_from_slice(&crc.to_le_bytes());
    assert!(parse_bds(&bytes).is_err());
}
