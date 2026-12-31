/// Keep the reverse proxy prefix shared by the native and OpenAI APIs.
pub(super) fn root(base: &str) -> &str {
    let base = base.trim_end_matches('/');
    base.strip_suffix("/v1").unwrap_or(base)
}
