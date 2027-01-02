pub mod definitions;
mod core {
    pub use galaris_core_http as http;
    pub use galaris_core_tls as tls;
}

pub mod catalog;
pub use catalog::{self as provider_catalog, resources as provider_resources, specialized as provider_specialized};
