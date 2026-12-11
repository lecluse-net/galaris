use crate::modules::Module;

pub(crate) mod archive;
pub(crate) mod avatar;
pub(crate) mod contracts;
pub(crate) mod creation;
mod dbadmin;
pub(crate) mod decision;
pub(crate) mod defaults;
pub(crate) mod dialogue;
pub(crate) mod directory;
pub(crate) mod edit;
pub(crate) mod inference;
pub(crate) mod management_read;
pub(crate) mod manager_transfer;
mod models;
pub(crate) mod policy;
pub(crate) mod preparation;
mod privileges;
pub(crate) mod setup_status;
pub(crate) mod share_directory;
pub(crate) mod structured_output;
pub(crate) mod team_membership;

pub(crate) const DEFAULT_CREATION_DRIVER: &str = "internal";

pub(crate) const MODULE: Module = Module {
    models: models::MODELS,
    privileges: privileges::DEFINITIONS,
    actions: &[&dbadmin::INITIAL_TITLES, &dbadmin::PRESERVE_GALARIS_IDENTITY],
    ..Module::new("app.agent")
};
