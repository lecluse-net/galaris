use crate::modules::Module;

pub(crate) mod acquisition;
pub(crate) mod round_requests;
mod books;
mod carddav;
mod comparison;
mod coordinates;
pub(crate) use carddav::probe as test_carddav;
mod directory;
pub(crate) mod directory_resources;
mod discovery;
mod edits;
pub(crate) use edits::messenger::{canonical_contact_user_id, observe_messenger};
#[cfg(target_os = "linux")]
mod forget_http;
pub(crate) mod forgetting;
mod keys;
mod mail_key;
pub(crate) mod mcp;
mod merge;
pub(crate) mod memory_port;
mod models;
#[cfg(not(any(test, galaris_coverage)))]
use galaris_app_contact::phone;
#[cfg(any(test, galaris_coverage))]
mod phone;
mod phone_key;
mod privileges;
pub(crate) mod reachable;
pub(crate) mod reconciliation;
pub(crate) mod reference;
pub(crate) mod resources;
mod router;
#[cfg(target_os = "linux")]
pub(crate) use forget_http::routes as forget_routes;
pub(crate) use router::{routes, unconfigured_forget};

pub(crate) const MODULE: Module = Module {
    models: models::MODELS,
    privileges: privileges::DEFINITIONS,
    ..Module::new("app.contact")
};

pub(crate) use directory::is_known_mail_contact;
pub(crate) use edits::observe_sent_recipients;

pub(crate) const TOOL_INVENTORY: &str = include_str!("tools.json");
