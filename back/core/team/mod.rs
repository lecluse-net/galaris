use crate::modules::Module;

mod administration;
mod catalogue;
mod models;
mod privileges;
mod user_memberships;

#[cfg(test)]
mod tests;

pub(crate) use catalogue::{Team, get, lock_active, lock_active_groups, page};
pub(crate) use user_memberships::{
    UserTeam, assign_initial_teams, audit, audit_agent_membership, audit_agent_memberships,
    has_active_manager, lock_member_users, routes as user_routes, teams_for_users,
};

pub(crate) const MODULE: Module = Module {
    models: models::MODELS,
    privileges: privileges::DEFINITIONS,
    ..Module::new("core.team")
};
