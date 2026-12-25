//! Shared TLS policy for explicit Rustls clients and provider-less HTTP clients.
use rustls::crypto::CryptoProvider;

pub(crate) fn provider() -> CryptoProvider {
    #[expect(deprecated, reason = "The pinned ring backend has no post-quantum key exchange. Changing TLS backends requires a separate dependency review.")]
    rustls::crypto::ring::default_provider()
}

pub(crate) fn install_default() {
    if CryptoProvider::get_default().is_none() {
        // Another worker may win the process-wide installation race.
        let _ = provider().install_default();
    }
}
