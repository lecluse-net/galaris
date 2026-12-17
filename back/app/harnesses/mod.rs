use crate::modules::Module;

mod administration;
pub(crate) use administration::{
    DriverChoice, change_admin_harness, get_admin_harness, get_agent_work_blockers,
};
mod catalogue;
mod changes;
pub(crate) mod configuration;
mod dbadmin;
mod endpoints;
pub(crate) mod external;
mod models;
mod privileges;
mod router;

pub(crate) use configuration::driver_catalogue;
pub(crate) use router::{assign_endpoint, coexist_routes, routes};

/// Management requests can reach Rust while the Python workers still own
/// execution. Never use their declarations to authorize a native run.
#[derive(Clone, Copy, PartialEq, Eq)]
enum ExecutionHost {
    Native,
    Python,
}

pub(crate) const MODULE: Module = Module {
    models: models::MODELS,
    actions: &[&dbadmin::ARCHIVE_HERMES],
    reconcilers: &[&dbadmin::RETIRE_ASSIGNMENTS],
    privileges: privileges::DEFINITIONS,
    ..Module::new("app.harnesses")
};
