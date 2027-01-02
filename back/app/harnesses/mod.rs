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
#[cfg(any(test, galaris_coverage))]
mod endpoint_url;
#[cfg(not(any(test, galaris_coverage)))]
use galaris_app_harnesses::endpoint_url;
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

pub(crate) mod execution_port;
