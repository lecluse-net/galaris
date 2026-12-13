use crate::modules::Module;

mod administration;
mod models;
mod privileges;
mod user_memberships;

#[cfg(test)]
mod tests;

pub(crate) use user_memberships::{
    assign_manager, audit, audit_agent_membership, routes as user_routes, set_membership,
};

pub(crate) const MODULE: Module = Module {
    models: models::MODELS,
    privileges: privileges::DEFINITIONS,
    ..Module::new("core.team")
};
