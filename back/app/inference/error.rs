//! Errors reported by provider wire adapters before domain-level handling.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WireError {
    InvalidRequest(&'static str),
    Forbidden,
    Unavailable(&'static str),
    Provider(&'static str),
    Protocol(&'static str),
}
