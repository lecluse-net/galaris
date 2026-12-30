// The aggregate harness keeps qualified test names, test-only hooks and coverage maps.
// The server links the same sources through their workspace libraries.
#[cfg(any(test, galaris_coverage))]
pub(crate) mod backup_validation;
#[cfg(not(any(test, galaris_coverage)))]
pub(crate) use galaris_core_backup_validation as backup_validation;
#[cfg(any(test, galaris_coverage))]
pub(crate) mod buffers;
#[cfg(not(any(test, galaris_coverage)))]
pub(crate) use galaris_core_buffers as buffers;
pub mod authorize;
pub mod database;
pub mod dbadmin;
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
pub(crate) mod release;
#[cfg(not(any(test, galaris_coverage)))]
pub(crate) use galaris_core_release as release;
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
pub(crate) mod websocket;

pub(crate) use buffers::allocation_capacity;
pub(crate) use editorial::decimal_digit;
