use crate::core::http::ApiError;
use axum::http::StatusCode;
pub fn unavailable() -> ApiError {
    ApiError::new(StatusCode::FORBIDDEN, "Editor access unavailable")
}
pub fn encode_path(path: &str) -> Result<String, ApiError> {
    use std::fmt::Write as _;
    // Axum has decoded one level. Check the additional layer decoded by the
    // broker before encoding a fresh, relative request target.
    let bytes = path.as_bytes();
    let mut decoded = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%'
            && let Some(byte) = path.get(index+1..index+3)
                .and_then(|hex| u8::from_str_radix(hex, 16).ok())
        {
            decoded.push(byte);
            index += 3;
        } else {
            decoded.push(bytes[index]);
            index += 1;
        }
    }
    for value in [bytes, decoded.as_slice()] {
        if value.starts_with(b"/")
            || value.iter().any(|b| *b == b'\\' || *b < b' ')
            || value.split(|b| *b == b'/').any(|part| part == b"..")
        {
            return Err(unavailable());
        }
    }
    let mut result = String::new();
    for &byte in bytes {
        if byte.is_ascii_alphanumeric() || b"/._-~".contains(&byte) {
            result.push(char::from(byte));
        } else {
            let _ = write!(result, "%{byte:02X}");
        }
    }
    Ok(result)
}
pub fn navigation(file: Option<&str>, view: Option<&str>) -> serde_json::Value {
    serde_json::json!({"file": file, "view": view.unwrap_or("changes")})
}
