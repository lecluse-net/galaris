use serde_json::Value;
use base64::{Engine, engine::general_purpose::STANDARD};
pub fn identifier(value: &Value) -> Option<String> {
    match value {
        Value::String(id) if !id.trim().is_empty() => Some(id.trim().to_owned()),
        Value::Number(id) if id.is_i64() || id.is_u64() => Some(id.to_string()),
        _ => None,
    }
}
pub fn decode(data: &Value, id: &str, limit: u64) -> Option<Vec<u8>> {
    if let Some(remote) = data.get("file_id")
        && identifier(remote).as_deref() != Some(id)
    {
        return None;
    }
    let encoded = data["base64"].as_str()?;
    let encoded = encoded.strip_prefix("base64://").unwrap_or(encoded);
    if encoded.len() as u64 > limit.div_ceil(3).saturating_mul(4) {
        return None;
    }
    let bytes = STANDARD.decode(encoded).ok()?;
    if bytes.len() as u64 > limit {
        return None;
    }
    if let Some(size) = data.get("file_size") {
        let size = size.as_u64().or_else(|| size.as_str()?.parse().ok())?;
        if size != bytes.len() as u64 {
            return None;
        }
    }
    Some(bytes)
}
