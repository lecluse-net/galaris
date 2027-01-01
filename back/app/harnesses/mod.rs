use crate::modules::Module;

mod administration;
pub(crate) use administration::{
    DriverChoice, authorize_agent_work_blockers, authorize_harness_receipt, change_admin_harness,
    get_admin_harness, get_agent_work_blockers,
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

pub(crate) use configuration::{DriverPolicy, driver_catalogue};
pub(crate) use router::{assign_endpoint, read_blockers, routes};

pub(crate) const MODULE: Module = Module {
    models: models::MODELS,
    actions: &[&dbadmin::ARCHIVE_HERMES],
    reconcilers: &[&dbadmin::RETIRE_ASSIGNMENTS],
    privileges: privileges::DEFINITIONS,
    ..Module::new("app.harnesses")
};
