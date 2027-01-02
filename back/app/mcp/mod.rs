use crate::modules::Module;

use galaris_app_mcp::schema;
pub(crate) mod arguments;
pub(crate) mod round_requests;
mod credentials;
pub(crate) mod documentation;
mod file_directory;
#[cfg(test)]
pub(crate) use file_directory::seed_goal;
mod models;
pub(crate) mod native;
mod principal;
pub(crate) mod process_requests;
mod privileges;
pub(crate) mod system;
pub(crate) mod tokens;
mod tools;
mod transport;

#[cfg(test)]
mod tests;

pub(crate) use principal::{accounting_agent, lock_visible_principal, lock_visible_token};
pub(crate) use transport::routes;

pub(crate) const MODULE: Module = Module {
    models: models::MODELS,
    privileges: privileges::DEFINITIONS,
    ..Module::new("app.mcp")
};

#[cfg(test)]
pub(crate) use tests::{exercise_project, exercise_archive_read};
#[cfg(all(test,target_os = "linux"))]
pub(crate) use tests::file_search::exercise as exercise_file_search;
#[cfg(test)]
pub(crate) use tests::response as test_response;

pub(crate) mod execution_port;
