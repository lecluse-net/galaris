#[cfg(any(test, galaris_coverage))]
pub(crate) mod backup;
#[cfg(not(any(test, galaris_coverage)))]
pub(crate) use galaris_core_backup as backup;
// The aggregate harness keeps qualified test names, test-only hooks and coverage maps.
// The server links the same sources through their workspace libraries.
#[cfg(any(test, galaris_coverage))]
pub(crate) mod buffers;
#[cfg(not(any(test, galaris_coverage)))]
pub(crate) use galaris_core_buffers as buffers;
#[cfg(any(test, galaris_coverage))]
pub mod authorize;
#[cfg(not(any(test, galaris_coverage)))]
pub use galaris_core_authorize as authorize;
#[cfg(any(test, galaris_coverage))]
pub mod crypto;
#[cfg(not(any(test, galaris_coverage)))]
pub use galaris_core_crypto as crypto;
#[cfg(any(test, galaris_coverage))]
pub mod database {
    use super::{dbadmin, settings as galaris_core_settings};
    include!("database/mod.rs");
}
#[cfg(not(any(test, galaris_coverage)))]
pub use galaris_core_database as database;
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
#[cfg(any(test, galaris_coverage))]
pub mod http;
#[cfg(not(any(test, galaris_coverage)))]
pub use galaris_core_http as http;
#[cfg(any(test, galaris_coverage))]
pub(crate) mod outbound_https {
    use super::{settings as galaris_core_settings, tls as galaris_core_tls};
    include!("outbound_https/mod.rs");
}
#[cfg(not(any(test, galaris_coverage)))]
pub(crate) use galaris_core_outbound_https as outbound_https;
#[cfg(any(test, galaris_coverage))]
pub mod params;
#[cfg(not(any(test, galaris_coverage)))]
pub use galaris_core_params as params;
#[cfg(any(test, galaris_coverage))]
pub mod settings;
#[cfg(not(any(test, galaris_coverage)))]
pub use galaris_core_settings as settings;
#[cfg(any(test, galaris_coverage))]
pub(crate) mod storage;
#[cfg(not(any(test, galaris_coverage)))]
pub(crate) use galaris_core_storage as storage;
#[cfg(any(test, galaris_coverage))]
pub(crate) mod store;
#[cfg(not(any(test, galaris_coverage)))]
pub(crate) use galaris_core_store as store;
#[cfg(any(test, galaris_coverage))]
pub(crate) mod tls;
#[cfg(not(any(test, galaris_coverage)))]
pub(crate) use galaris_core_tls as tls;
#[cfg(any(test, galaris_coverage))]
pub mod user;
#[cfg(not(any(test, galaris_coverage)))]
pub use galaris_core_user as user;
#[cfg(any(test, galaris_coverage))]
pub(crate) mod util;
#[cfg(not(any(test, galaris_coverage)))]
pub(crate) use galaris_core_util as util;
#[cfg(any(test, galaris_coverage))]
pub(crate) mod websocket;
#[cfg(not(any(test, galaris_coverage)))]
pub(crate) use galaris_core_websocket as websocket;

pub(crate) use buffers::allocation_capacity;
#[cfg(any(test, galaris_coverage))]
pub(crate) use editorial::decimal_digit;
