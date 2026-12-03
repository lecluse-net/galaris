use base64::{Engine as _, engine::general_purpose::STANDARD};
pub(crate) use galaris_runtime_protocol::sse::Decoder;
use serde_json::Value;

const CHUNK_BYTES: usize = 64 * 1024;

pub(crate) fn decode_frame(
    decoder: &mut Decoder,
    frame: &Value,
    mut emit: impl FnMut(&str) -> Result<(), &'static str>,
) -> Result<(), &'static str> {
    let encoded = frame["chunk"].as_str().ok_or("missing SSE chunk")?;
    if encoded.len() > CHUNK_BYTES.div_ceil(3) * 4 {
        return Err("SSE chunk exceeded its bound");
    }
    let chunk = STANDARD.decode(encoded).map_err(|_| "invalid SSE chunk")?;
    if chunk.len() > CHUNK_BYTES {
        return Err("SSE chunk exceeded its bound");
    }
    decoder.push(&chunk, |data, _| {
        let data = std::str::from_utf8(data)
            .map_err(|_| "invalid SSE UTF-8")?
            .trim();
        if !data.is_empty() {
            emit(data)?;
        }
        Ok(())
    })
}
