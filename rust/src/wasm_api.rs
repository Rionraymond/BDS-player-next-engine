//! Minimal WebAssembly surface for bounded stereo PCM-to-BDS1 encoding.

use crate::encoder::{BdsEncoder, DsdBdsBlockEncoder};
use crate::decoder::BdsBlockDecoder;
use crate::Profile;
use serde_json::Value;
use wasm_bindgen::prelude::*;

#[wasm_bindgen]
pub struct WasmBdsEncoder {
    inner: Option<BdsEncoder>,
}

#[wasm_bindgen]
impl WasmBdsEncoder {
    #[wasm_bindgen(constructor)]
    pub fn new(
        profile: &str,
        sample_rate: u32,
        bit_depth: u8,
        frame_count: u64,
        metadata_json: &str,
    ) -> Result<WasmBdsEncoder, JsValue> {
        let selected = match profile {
            "BDS4" => Profile::Bds4,
            "BDS8" => Profile::Bds8,
            _ => return Err(JsValue::from_str("profile must be BDS4 or BDS8")),
        };
        let metadata: Value = serde_json::from_str(metadata_json)
            .map_err(|e| JsValue::from_str(&format!("invalid metadata JSON: {e}")))?;
        let encoder = BdsEncoder::new(selected, sample_rate, bit_depth, frame_count, metadata)
            .map_err(|e| JsValue::from_str(&e.to_string()))?;
        Ok(Self { inner: Some(encoder) })
    }

    /// Append a bounded block of normalized floating-point stereo PCM.
    pub fn process(&mut self, left: &[f32], right: &[f32]) -> Result<(), JsValue> {
        let encoder = self.inner.as_mut()
            .ok_or_else(|| JsValue::from_str("encoder is finalized or aborted"))?;
        let left64: Vec<f64> = left.iter().map(|v| *v as f64).collect();
        let right64: Vec<f64> = right.iter().map(|v| *v as f64).collect();
        encoder.process(&left64, &right64)
            .map_err(|e| JsValue::from_str(&e.to_string()))
    }

    pub fn processed_frames(&self) -> Result<u64, JsValue> {
        self.inner.as_ref().map(BdsEncoder::processed_frames)
            .ok_or_else(|| JsValue::from_str("encoder is finalized or aborted"))
    }

    pub fn declared_frames(&self) -> Result<u64, JsValue> {
        self.inner.as_ref().map(BdsEncoder::declared_frames)
            .ok_or_else(|| JsValue::from_str("encoder is finalized or aborted"))
    }

    /// Current channel statistics, including overloads and near-full-scale counts.
    pub fn stats_json(&self) -> Result<String, JsValue> {
        let encoder = self.inner.as_ref()
            .ok_or_else(|| JsValue::from_str("encoder is finalized or aborted"))?;
        let left = encoder.left_stats();
        let right = encoder.right_stats();
        let value = serde_json::json!({
            "processed_frames": encoder.processed_frames(),
            "declared_frames": encoder.declared_frames(),
            "left": {
                "symbols_processed": left.symbols_processed,
                "near_full_scale_count": left.clipped_input_count,
                "overload_count": left.overload_count,
                "peak_state_1": left.peak_state_1,
                "peak_state_2": left.peak_state_2,
                "symbol_mean": left.symbol_mean()
            },
            "right": {
                "symbols_processed": right.symbols_processed,
                "near_full_scale_count": right.clipped_input_count,
                "overload_count": right.overload_count,
                "peak_state_1": right.peak_state_1,
                "peak_state_2": right.peak_state_2,
                "symbol_mean": right.symbol_mean()
            }
        });
        serde_json::to_string(&value).map_err(|e| JsValue::from_str(&e.to_string()))
    }

    /// Finalize the BDS1 v1 header and return the complete .bds file bytes.
    pub fn finalize(&mut self) -> Result<Vec<u8>, JsValue> {
        let encoder = self.inner.take()
            .ok_or_else(|| JsValue::from_str("encoder is already finalized or aborted"))?;
        encoder.finalize().map_err(|e| JsValue::from_str(&e.to_string()))
    }

    pub fn abort(&mut self) {
        self.inner = None;
    }
}

/// WebAssembly encoder that emits bounded payload chunks for browser-side file spooling.
/// It preserves the exact BDS1 v1 container and only changes where output bytes are stored.
#[wasm_bindgen]
pub struct WasmBdsStreamEncoder {
    inner: Option<crate::encoder::BdsStreamEncoder>,
}

#[wasm_bindgen]
impl WasmBdsStreamEncoder {
    #[wasm_bindgen(constructor)]
    pub fn new(
        profile: &str,
        sample_rate: u32,
        bit_depth: u8,
        frame_count: u64,
        metadata_json: &str,
    ) -> Result<WasmBdsStreamEncoder, JsValue> {
        let selected = match profile {
            "BDS4" => Profile::Bds4,
            "BDS8" => Profile::Bds8,
            _ => return Err(JsValue::from_str("profile must be BDS4 or BDS8")),
        };
        let metadata: Value = serde_json::from_str(metadata_json)
            .map_err(|e| JsValue::from_str(&format!("invalid metadata JSON: {e}")))?;
        let encoder = crate::encoder::BdsStreamEncoder::new(
            selected, sample_rate, bit_depth, frame_count, metadata,
        ).map_err(|e| JsValue::from_str(&e.to_string()))?;
        Ok(Self { inner: Some(encoder) })
    }

    /// Initial placeholder header and metadata. Write this before payload chunks.
    pub fn prefix(&self) -> Result<Vec<u8>, JsValue> {
        self.inner.as_ref().map(crate::encoder::BdsStreamEncoder::prefix)
            .ok_or_else(|| JsValue::from_str("encoder is finalized or aborted"))
    }

    /// Process one bounded stereo block and return only newly completed payload bytes.
    pub fn process(&mut self, left: &[f32], right: &[f32]) -> Result<Vec<u8>, JsValue> {
        let encoder = self.inner.as_mut()
            .ok_or_else(|| JsValue::from_str("encoder is finalized or aborted"))?;
        let left64: Vec<f64> = left.iter().map(|v| *v as f64).collect();
        let right64: Vec<f64> = right.iter().map(|v| *v as f64).collect();
        encoder.process(&left64, &right64)
            .map_err(|e| JsValue::from_str(&e.to_string()))
    }

    /// Drain finite-stream interpolation latency before collecting final statistics.
    pub fn flush_dsp(&mut self) -> Result<Vec<u8>, JsValue> {
        let encoder = self.inner.as_mut()
            .ok_or_else(|| JsValue::from_str("encoder is finalized or aborted"))?;
        encoder.flush_dsp().map_err(|e| JsValue::from_str(&e.to_string()))
    }

    pub fn stats_json(&self) -> Result<String, JsValue> {
        let encoder = self.inner.as_ref()
            .ok_or_else(|| JsValue::from_str("encoder is finalized or aborted"))?;
        let left = encoder.left_stats();
        let right = encoder.right_stats();
        let value = serde_json::json!({
            "processed_frames": encoder.processed_frames(),
            "declared_frames": encoder.declared_frames(),
            "left": {
                "symbols_processed": left.symbols_processed,
                "near_full_scale_count": left.clipped_input_count,
                "overload_count": left.overload_count,
                "peak_state_1": left.peak_state_1,
                "peak_state_2": left.peak_state_2,
                "symbol_mean": left.symbol_mean()
            },
            "right": {
                "symbols_processed": right.symbols_processed,
                "near_full_scale_count": right.clipped_input_count,
                "overload_count": right.overload_count,
                "peak_state_1": right.peak_state_1,
                "peak_state_2": right.peak_state_2,
                "symbol_mean": right.symbol_mean()
            }
        });
        serde_json::to_string(&value).map_err(|e| JsValue::from_str(&e.to_string()))
    }

    /// Final 44-byte header followed by any final partial payload byte.
    /// Append the tail, then seek to byte zero and overwrite the placeholder header.
    pub fn finalize(&mut self) -> Result<Vec<u8>, JsValue> {
        let encoder = self.inner.take()
            .ok_or_else(|| JsValue::from_str("encoder is already finalized or aborted"))?;
        encoder.finalize().map_err(|e| JsValue::from_str(&e.to_string()))
    }

    pub fn abort(&mut self) {
        self.inner = None;
    }
}

/// WebAssembly entry point for bounded-memory DSF channel-block → BDS8 encoding.
#[wasm_bindgen]
pub struct WasmDsdBdsBlockEncoder {
    inner: Option<DsdBdsBlockEncoder>,
}

#[wasm_bindgen]
impl WasmDsdBdsBlockEncoder {
    #[wasm_bindgen(constructor)]
    pub fn new(
        native_rate_hz: u32,
        sample_count_per_channel: u64,
        bit_depth: u8,
        metadata_json: &str,
    ) -> Result<WasmDsdBdsBlockEncoder, JsValue> {
        let metadata: Value = serde_json::from_str(metadata_json)
            .map_err(|e| JsValue::from_str(&format!("invalid metadata JSON: {e}")))?;
        let encoder = DsdBdsBlockEncoder::new(
            native_rate_hz, sample_count_per_channel, bit_depth, metadata,
        ).map_err(|e| JsValue::from_str(&e.to_string()))?;
        Ok(Self { inner: Some(encoder) })
    }

    pub fn prefix(&self) -> Result<Vec<u8>, JsValue> {
        self.inner.as_ref().map(DsdBdsBlockEncoder::prefix)
            .ok_or_else(|| JsValue::from_str("encoder is finalized or aborted"))
    }

    /// Process one DSF channel-block pair. The final block's padding is excluded
    /// by valid_bits; DSF bit order is least-significant bit first.
    pub fn process_dsf_block(
        &mut self, left_bytes: &[u8], right_bytes: &[u8], valid_bits: u32,
    ) -> Result<Vec<u8>, JsValue> {
        let encoder = self.inner.as_mut()
            .ok_or_else(|| JsValue::from_str("encoder is finalized or aborted"))?;
        encoder.process_dsf_block(left_bytes, right_bytes, valid_bits)
            .map_err(|e| JsValue::from_str(&e.to_string()))
    }

    pub fn flush_dsd(&mut self) -> Result<Vec<u8>, JsValue> {
        let encoder = self.inner.as_mut()
            .ok_or_else(|| JsValue::from_str("encoder is finalized or aborted"))?;
        encoder.flush_dsd().map_err(|e| JsValue::from_str(&e.to_string()))
    }

    pub fn flush_dsp(&mut self) -> Result<Vec<u8>, JsValue> {
        let encoder = self.inner.as_mut()
            .ok_or_else(|| JsValue::from_str("encoder is finalized or aborted"))?;
        encoder.flush_dsp().map_err(|e| JsValue::from_str(&e.to_string()))
    }

    pub fn stats_json(&self) -> Result<String, JsValue> {
        let encoder = self.inner.as_ref()
            .ok_or_else(|| JsValue::from_str("encoder is finalized or aborted"))?;
        let left = encoder.left_stats();
        let right = encoder.right_stats();
        let value = serde_json::json!({
            "processed_bits": encoder.processed_bits(),
            "expected_bits": encoder.expected_bits(),
            "processed_frames": encoder.processed_pcm_frames(),
            "declared_frames": encoder.declared_pcm_frames(),
            "left": {
                "symbols_processed": left.symbols_processed,
                "near_full_scale_count": left.clipped_input_count,
                "overload_count": left.overload_count,
                "peak_state_1": left.peak_state_1,
                "peak_state_2": left.peak_state_2,
                "symbol_mean": left.symbol_mean()
            },
            "right": {
                "symbols_processed": right.symbols_processed,
                "near_full_scale_count": right.clipped_input_count,
                "overload_count": right.overload_count,
                "peak_state_1": right.peak_state_1,
                "peak_state_2": right.peak_state_2,
                "symbol_mean": right.symbol_mean()
            }
        });
        serde_json::to_string(&value).map_err(|e| JsValue::from_str(&e.to_string()))
    }

    pub fn finalize(&mut self) -> Result<Vec<u8>, JsValue> {
        let encoder = self.inner.take()
            .ok_or_else(|| JsValue::from_str("encoder is already finalized or aborted"))?;
        encoder.finalize().map_err(|e| JsValue::from_str(&e.to_string()))
    }

    pub fn abort(&mut self) { self.inner = None; }
}


/// WebAssembly block decoder for a BDS1 header/metadata prefix and streamed payload.
#[wasm_bindgen]
pub struct WasmBdsBlockDecoder {
    inner: Option<BdsBlockDecoder>,
}

#[wasm_bindgen]
impl WasmBdsBlockDecoder {
    #[wasm_bindgen(constructor)]
    pub fn new(header_bytes: &[u8], metadata_bytes: &[u8]) -> Result<WasmBdsBlockDecoder, JsValue> {
        let decoder = BdsBlockDecoder::new(header_bytes, metadata_bytes)
            .map_err(|e| JsValue::from_str(&e.to_string()))?;
        Ok(Self { inner: Some(decoder) })
    }

    /// Decode one payload chunk. Returned Float64Array is interleaved L,R.
    pub fn process_payload_chunk(&mut self, bytes: &[u8]) -> Result<Vec<f64>, JsValue> {
        let decoder = self.inner.as_mut()
            .ok_or_else(|| JsValue::from_str("decoder is finalized or aborted"))?;
        let block = decoder.process_payload_chunk(bytes)
            .map_err(|e| JsValue::from_str(&e.to_string()))?;
        Ok(interleave_pcm(block.left, block.right))
    }

    /// Validate final byte count, Radix-3 padding, and CRC32, then drain PCM tail.
    pub fn finish(&mut self) -> Result<Vec<f64>, JsValue> {
        let decoder = self.inner.as_mut()
            .ok_or_else(|| JsValue::from_str("decoder is finalized or aborted"))?;
        let block = decoder.finish().map_err(|e| JsValue::from_str(&e.to_string()))?;
        Ok(interleave_pcm(block.left, block.right))
    }

    pub fn frames_emitted(&self) -> Result<u64, JsValue> {
        self.inner.as_ref().map(BdsBlockDecoder::frames_emitted)
            .ok_or_else(|| JsValue::from_str("decoder is finalized or aborted"))
    }

    pub fn declared_frames(&self) -> Result<u64, JsValue> {
        self.inner.as_ref().map(|decoder| decoder.header.frame_count)
            .ok_or_else(|| JsValue::from_str("decoder is finalized or aborted"))
    }

    pub fn sample_rate(&self) -> Result<u32, JsValue> {
        self.inner.as_ref().map(|decoder| decoder.header.sample_rate)
            .ok_or_else(|| JsValue::from_str("decoder is finalized or aborted"))
    }

    pub fn bit_depth(&self) -> Result<u8, JsValue> {
        self.inner.as_ref().map(|decoder| decoder.header.bit_depth)
            .ok_or_else(|| JsValue::from_str("decoder is finalized or aborted"))
    }

    pub fn abort(&mut self) { self.inner = None; }
}

fn interleave_pcm(left: Vec<f64>, right: Vec<f64>) -> Vec<f64> {
    let mut output = Vec::with_capacity(left.len().saturating_mul(2));
    for (left_sample, right_sample) in left.into_iter().zip(right) {
        output.push(left_sample);
        output.push(right_sample);
    }
    output
}
