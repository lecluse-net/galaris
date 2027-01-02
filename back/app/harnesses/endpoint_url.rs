use axum::http::StatusCode;
use crate::core::http::ApiError;
use url::Url;
pub fn invalid(message: &'static str) -> ApiError {
    ApiError::new(StatusCode::UNPROCESSABLE_ENTITY, message)
}
pub fn normalized(value: &str) -> Result<String, ApiError> {
    let value = value.trim().trim_end_matches('/');
    let absolute = || invalid("Harness base_url must be an absolute http:// or https:// URL.");
    // A literal backslash in a path is data. In the authority, parsers may
    // disagree on where the destination ends, so never send credentials there.
    let (scheme, rest) = value.split_once("://").ok_or_else(absolute)?;
    let (authority, path) = rest.split_at(rest.find('/').unwrap_or(rest.len()));
    if authority.contains('\\') || authority.is_empty() || value.contains('\0') {
        return Err(absolute());
    }
    let value = format!("{scheme}://{authority}{}", path.replace('\\', "%5C"));
    let parsed = Url::parse(&value).map_err(|_| absolute())?;
    if !matches!(parsed.scheme(), "http" | "https") || !parsed.has_host()
    {
        return Err(absolute());
    }
    if !parsed.username().is_empty() || parsed.password().is_some()
        || parsed.query().is_some() || parsed.fragment().is_some()
    {
        return Err(invalid("Harness base_url cannot contain credentials, a query, or a fragment."));
    }
    Ok(value)
}
