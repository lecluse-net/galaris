use crate::modules::Module;

pub(crate) mod archive;
pub(crate) mod avatar;
pub(crate) mod creation;
pub(crate) use creation::preferences::voice_selection;
mod dbadmin;
pub(crate) mod defaults;
pub(crate) mod dialogue;
pub(crate) mod directory;
pub(crate) use directory::data_usages;
pub(crate) mod edit;
mod entities;
#[cfg(test)]
pub(crate) use entities::lock_quota_owner;
pub(crate) use entities::{
    contacts::{
        label_in, lock_delegation_peer, lock_label, lock_managed_label, lock_presentation,
        lock_team_members, managed_driver_options, managed_options,
    },
    lock_active_internal_manager, lock_active_manager, lock_active_profile, lock_approval_owner,
    lock_authorization_version, lock_live_for_update, lock_managed, lock_managed_active,
    lock_managed_for_update, lock_managed_ids, lock_managed_manager, lock_managed_managers,
    lock_manager, lock_manager_language, lock_requester_driver,
    lock_scheduled_requester, lock_skill_owners, managed, managed_all, manager, owned_ids,
    profiles::{
        ConversationProfile, clear_model_voices, lock_analysis_profile, lock_by_code,
        lock_conversation_profile, lock_driver, lock_external_instructions,
        lock_initial_console_agent, lock_managed_driver, lock_managed_identity, lock_profile_in,
        lock_work_profile, managed_driver, profile_in, profiles_in, voice_profile,
    },
};
pub(crate) mod execution;
pub(crate) mod management_read;
pub(crate) mod manager_transfer;
pub(crate) mod memory_source;
mod models;
pub(crate) mod openai;
pub(crate) mod preparation;
mod privileges;
pub(crate) mod prompts;
mod service;
pub(crate) use service::get;
pub(crate) mod setup_status;
pub(crate) mod share_directory;
pub(crate) mod team_membership;

pub(crate) const DEFAULT_CREATION_DRIVER: &str = "internal";

pub(crate) const MODULE: Module = Module {
    models: models::MODELS,
    privileges: privileges::DEFINITIONS,
    actions: &[&dbadmin::INITIAL_TITLES, &dbadmin::PRESERVE_GALARIS_IDENTITY],
    ..Module::new("app.agent")
};
