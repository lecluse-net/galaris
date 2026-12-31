pub(super) fn base_url(base: &str) -> String {
    format!("{}/v1", super::endpoint::root(base))
}
