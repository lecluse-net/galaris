pub(crate) mod backup;
// The aggregate harness keeps qualified test names, test-only hooks and coverage maps.
// The server links the same sources through their workspace libraries.
#[cfg(any(test, galaris_coverage))]
pub(crate) mod buffers;
#[cfg(not(any(test, galaris_coverage)))]
pub(crate) use galaris_core_buffers as buffers;
pub mod authorize;
#[cfg(any(test, galaris_coverage))]
pub mod crypto;
#[cfg(not(any(test, galaris_coverage)))]
pub use galaris_core_crypto as crypto;
pub mod database;
#[cfg(any(test, galaris_coverage))]
#[path = "database/tests/dbadmin.rs"]
pub mod dbadmin;
#[cfg(not(any(test, galaris_coverage)))]
pub use ::dbadmin;
#[cfg(any(test, galaris_coverage))]
pub(crate) mod editorial;
#[cfg(not(any(test, galaris_coverage)))]
pub(crate) use galaris_core_editorial as editorial;
#[cfg(any(test, galaris_coverage))]
pub(crate) mod events;
#[cfg(not(any(test, galaris_coverage)))]
pub(crate) use galaris_core_events as events;
#[cfg(any(test, galaris_coverage))]
pub mod health;
#[cfg(not(any(test, galaris_coverage)))]
pub use galaris_core_health as health;
pub mod http;
pub(crate) mod outbound_https;
pub mod params;
#[cfg(any(test, galaris_coverage))]
pub mod settings;
#[cfg(not(any(test, galaris_coverage)))]
pub use galaris_core_settings as settings;
pub(crate) mod storage;
pub(crate) mod store;
pub(crate) mod team;
#[cfg(any(test, galaris_coverage))]
pub(crate) mod tls;
#[cfg(not(any(test, galaris_coverage)))]
pub(crate) use galaris_core_tls as tls;
pub mod user;
#[cfg(any(test, galaris_coverage))]
pub(crate) mod util;
#[cfg(not(any(test, galaris_coverage)))]
pub(crate) use galaris_core_util as util;
pub(crate) mod websocket;

pub(crate) use buffers::allocation_capacity;
pub(crate) use editorial::decimal_digit;
