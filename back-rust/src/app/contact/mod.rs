use crate::modules::Module;

mod coordinates;
mod directory;
mod discovery;
mod edits;
#[cfg(target_os = "linux")]
mod forget_http;
pub(crate) mod forgetting;
mod keys;
mod mail_key;
pub(crate) mod mcp;
mod merge;
mod models;
mod phone_key;
mod privileges;
pub(crate) mod reference;
pub(crate) mod resources;
mod router;
pub(crate) use router::routes;
#[cfg(target_os = "linux")]
pub(crate) use forget_http::routes as forget_routes;

pub(crate) const MODULE: Module = Module {
    models: models::MODELS,
    privileges: privileges::DEFINITIONS,
    ..Module::new("app.contact")
};
