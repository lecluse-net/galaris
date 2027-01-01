pub mod archive;
pub mod avatar;
pub mod configuration;
pub mod creation;
pub use creation::preferences::voice_selection;
mod dbadmin;
pub mod defaults;
pub mod dialogue;
pub mod directory;
pub mod edit;
mod entities;
#[cfg(test)]
pub use entities::lock_quota_owner;
pub use entities::{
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
        ConversationProfile, clear_model_voices, lock_by_code,
        lock_conversation_profile, lock_driver, lock_external_instructions,
        lock_initial_console_agent, lock_managed_driver, lock_managed_identity, lock_profile_in,
        lock_work_profile, managed_driver, profile_in, profiles_in, voice_profile,
    },
};
pub mod lifecycle;
pub mod management_read;
pub mod manager_transfer;
pub mod memory_source;
mod models;
pub mod openai;
pub mod preparation;
mod privileges;
mod service;
pub use service::get;
pub mod setup_status;
pub mod team_membership;

pub const DEFAULT_CREATION_DRIVER: &str = "internal";

pub use models::MODELS;
pub use privileges::DEFINITIONS as PRIVILEGES;
pub const ACTIONS: &[&crate::core::dbadmin::module_actions::ModuleAction] =
    &[&dbadmin::INITIAL_TITLES, &dbadmin::PRESERVE_GALARIS_IDENTITY];

pub const TOOL_INVENTORY: &str = include_str!("tools.json");
